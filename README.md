# CloudCinema

CloudCinema 是一个本地 Python 小程序，用 rclone 作为 Google Drive 后端，为 PotPlayer、VLC、mpv、MPC-HC/MPC-BE 等播放器提供本地 HTTP 流式播放地址。

## 设计假设

- Python 不直接引用 rclone 的 Go 源码，而是调用本机 `rclone` 可执行文件。
- rclone 负责 Google Drive API、授权、Range 读取、VFS 缓存和 HTTP 服务。
- CloudCinema 负责配置、扫描、SQLite 索引、前端展示和播放器启动。
- CloudCinema 会用 LLM 从文件名提取标题、年份、季集号，再用 TMDb 或 Wikidata 补充中文片名、演员、封面和简介。
- 播放不是全量预下载，但看完整个文件时网络传输量仍接近文件大小。

## 运行

```powershell
python app.py --open
```

默认访问：

```text
http://127.0.0.1:8750/
```

也可以启动时写入初始配置：

```powershell
python app.py --open --config "D:\path\to\rclone.conf" --remote "gdrive:Movies"
```

## 配置

在页面中填写：

- `rclone`：通常填 `rclone`，或填 `rclone.exe` 的完整路径。
- `rclone.conf`：你的 rclone 配置文件路径；也可以填 rclone 配置目录，程序会自动使用其中的 `rclone.conf`。
- `remote 路径`：例如 `gdrive:Movies`。
- `使用 --drive-shared-with-me`：文件在“与我共享”中时可勾选。
- `扫描后提取标题和元数据`：启用后，扫描会跳过已经完成元数据的文件，只处理新增或失败的文件。
- `自定义播放器`：如果没有自动检测到 PotPlayer 等播放器，填播放器 exe 路径。

## 元数据

程序会读取项目根目录的 `.env`。支持这些变量：

```text
LLM_API_KEY=...
LLM_BASE_URL=https://dashscope.aliyuncs.com/compatible-mode/v1
LLM_MODEL=qwen3.6-plus
LLM_RPM=60
METADATA_WORKERS=16

# 可选；有它时优先用 TMDb，中文标题、演员和海报覆盖率更高。
TMDB_API_KEY=...
TMDB_LANGUAGE=zh-CN
```

也兼容 `DASHSCOPE_API_KEY`、`DASHSCOPE_BASE_URL`、`TMDB_BEARER_TOKEN`。

没有 `TMDB_API_KEY` 时会回退到 Wikidata 公共接口，能补充一部分中文名、年份、演员和图片。

元数据任务默认 16 并发；LLM 请求会按 `LLM_RPM` 限制请求启动速率。

LLM 解析结果会缓存在数据库的 `metadata_json` 中。普通扫描和“刷新元数据”只处理缺失或失败的文件，并复用已有 LLM 解析结果；“重抓元数据”会对全部文件复用 LLM 缓存重新查询外部元数据；“重跑 LLM”才会强制重新调用 LLM 并覆盖解析结果。

剧集会按剧名聚合，不按年份拆分；页面层级是“剧名 -> Season -> Episode”。

搜索支持模糊匹配，会匹配文件名、路径、标题、年份、季集、演员、简介、元数据来源/状态等字段。

## 工作流

1. 保存设置。
2. 点击“扫描视频”，程序会调用 `rclone lsjson`，并把视频文件和元数据写入 `data/cloudcinema.db`。
3. 点击“播放”，程序会启动 `rclone serve http`，生成本地 URL，再调用播放器打开。

扫描和元数据刷新会在后台任务中执行，页面会显示进度条和滚动日志。rclone 枚举远程文件时只能显示“正在扫描”，等 `lsjson` 返回文件列表后才会显示具体文件数量；元数据阶段会逐条显示当前处理的视频。

刷新页面不会停止后台任务，页面会从本地服务恢复当前任务进度。若 Python 服务进程被重启，正在运行的任务会标记为中断，需要重新启动扫描或元数据刷新。

## 数据文件

- SQLite：`data/cloudcinema.db`
- rclone serve 日志：`data/rclone-serve.log`
- 扫描/元数据任务日志：`data/jobs.log`
- 当前任务快照：`data/job-state.json`
- rclone VFS 缓存：`data/vfs-cache`

页面中的“清除 VFS 缓存”会先停止 rclone serve，再清空 `data/vfs-cache`。后台任务可以用“终止任务”取消；已开始的外部请求会先结束，新的条目不会继续处理。

## 说明

rclone HTTP 服务默认监听 `127.0.0.1:8787`，只给本机播放器使用。前端服务默认监听 `127.0.0.1:8750`。
