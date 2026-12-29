<p align="center">
    <img src="https://github.com/user-attachments/assets/a66896c7-33a6-463e-81fe-bacca3223191" style="align-self: center"/>
</p>

# 📺哔哩哔哩视频下载器（个人自用版）

> **说明**：本仓库为**个人自用修改版**（仅用于日常自用与归档），基于原作者项目 [lanyeeee/bilibili-video-downloader](https://github.com/lanyeeee/bilibili-video-downloader)（v0.2.1，MIT License）修改优化，重点修复了部分 CDN 节点 `403/404` 下载失败、`412` 风控限制与特殊/高级弹幕转换报错等问题，并新增了收藏夹跨页全选、并发提速调度与下载筛选管理等功能。

哔哩哔哩 bilibili B站 视频 下载器，普通视频、充电视频、番剧、电视剧、电影、课程 全都支持下载，图形界面 + nfo刮削 + 广告标记 + 字幕下载 + 弹幕下载，轻松将视频加入emby等媒体库。

## 📥 快速下载

请前往本自用版仓库的 [Release页面](https://github.com/inchme/bilibili-video-downloader/releases) 下载预编译的 Windows 程序（**注意：不要下到原作者旧版页面**）：

- **`bilibili-video-downloader_*_windows_x64_portable.zip`（推荐）**：便携版，解压后把 `bilibili-video-downloader.exe` 和 `com.lanyeeee.bilibili-video-downloader-ffmpeg.exe` 覆盖放回原目录即可使用，保留原有登录状态、配置与已下载视频。
- **`bilibili-video-downloader_*_windows_x64.exe`**：NSIS 安装包，适合首次安装到系统目录的用户。

原项目地址：[lanyeeee/bilibili-video-downloader](https://github.com/lanyeeee/bilibili-video-downloader)（欢迎给原作者点个 Star ⭐ 支持！）

## 🖥️图形界面

![](https://github.com/user-attachments/assets/73d4a9d7-644b-43f2-9b25-66212e8fd9a8)

## 🚀 个人自用版新增功能与修复

- **CDN 容灾与 `403/404` 自动回退**：选流时自动避开易返回 `403` 的部分华为云节点（`mirrorhw` / `mirrorhwo1` / `estghw`），在分片返回 `403`/`404` 时自动切换备用链接或健康 `upos` 镜像域名重试，并加入连续失败熔断保护与超过 10 分钟的长任务链接自动刷新。
- **并发提速与 4K 支持**：开启音视频流并行下载、2MB 分片、按活跃视频流公平调度与流式实时测速，在「下载任务」页顶部支持实时调整「同时下载」任务数（1–8）与「分片并发」数（1–32，立即生效）；普通视频、番剧、课程接口补齐 `fourk=1` 参数。
- **跨页全选与批量下载增强**：
  - **收藏夹**：新增「全选整个收藏夹」，自动跨所有分页拉取有效视频（跳过失效/不支持条目），支持缓存、取消与节流添加；
  - **UP 主投稿 / 稍后再看 / 历史记录 / 追番追剧 / 番剧**：翻页保留勾选、支持本页/跨页全选、过滤不可下载条目、显示批量添加进度与「停止添加」及失败汇总提示；
  - **分 P 弹窗**：新增「下载全部分P (N)」按钮。
- **下载任务管理与可靠性**：
  - 未完成列表支持按状态（下载中 / 排队中 / 已暂停 / 下载失败）筛选与关键词/BV 搜索，提供「全部继续 / 全部暂停 / 重试失败」快捷操作；
  - 已完成列表支持关键词/BV 搜索与「清空记录」（仅清空记录，不删除本地视频文件）；
  - 同视频 `(episode_type, aid, cid)` 未完成任务自动去重，重启后未完成任务立即显示分片进度条；
  - 固定工具栏、修复筛选隐藏后误操作、拦截全不选重启、修正设置项校验与拼写问题（含历史记录 TV/平板标签写反、`FmtSettings` `create_ts`、`AssDanmakuSettings` 数值校验）。
- **弹幕、章节与文件写入稳定性**：
  - 弹幕 XML 转 ASS 兼容模式 `1..=3`，遇到特殊/高级或异常单条弹幕时记录警告并跳过，不再导致整任务失败；
  - ASS 转换移入阻塞线程池并在失败时清理残留空文件，长视频并发分段拉取弹幕按段号排序，`CanvasConfig` 参数安全夹紧；
  - 章节/广告元数据获取失败时自动降级警告并跳过，不阻断 FFmpeg 合并；
  - 配置文件、任务进度与插件配置统一原子写入（含 Windows 瞬时文件锁重试），分片进度落盘按 2 秒节流，日志读取单行损坏跳过且实时日志上限约 3000 条。
- **风控重试与构建优化**：
  - 接口请求支持 `412` 退避重试、WBI 密钥缓存与 API 并发限流；Windows 保留文件名过滤与 MP4 完整性校验；
  - GitHub Actions `Publish.yml` 支持手动 `workflow_dispatch` 仅构建 Windows（带 Rust 缓存并自动兜底打包 FFmpeg）、可选一键发布 Release。

## ✨ 主要特性

| 特性         | 说明                                                                                                                                                              |
| :----------- | :---------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 🖥️图形界面   | 基于 [Tauri v2](https://v2.tauri.app/start/)，跨平台、现代、轻量、简洁、易用                                                                                      |
| ⚡分片与并发 | 音视频并行、2MB 分片、按活跃视频流公平调度与流式实时测速，顶部实时可调同时下载（1–8）与分片并发（1–32），也支持限速                                               |
| 🛡️CDN容灾    | 自动避开易 `403` 节点并在 `403`/`404` 时自动切换健康 `upos` 镜像重试，支持熔断与链接刷新                                                                          |
| 📁自定义命名 | `bv号` `标题` `分P` `发布时间` `UP昵称` 等自由组合目录结构与文件命名规则（自动过滤 Windows 非法/保留文件名）                                                      |
| 🔍视频搜索   | `视频(av/bv)` `番剧(ep/ss)` `课程(ep/ss)` `UP投稿/个人空间(uid)` `收藏夹(fid)`                                                                                    |
| 👤账号与批量 | **登录** `Cookie登录` `二维码登录`<br />**内容** `收藏夹(支持跨页全选)` `UP投稿(跨页全选)` `稍后再看(跨页全选)` `历史记录` `追番追剧`                             |
| 🎬视频下载   | **类型** `视频(合集、分P、充电视频)` `番剧(正片、PV、相关视频)` `课程` <br />**编码** `AVC` `HEVC` `AV1`<br />**画质** `8K` `杜比视界` `HDR` `4K` `AI智能修复` 等 |
| 🎵音频下载   | `无损` `杜比全景声` `192K` `132K` `64K`                                                                                                                           |
| 📝字幕下载   | 获取视频所有的CC字幕，以`srt`格式保存                                                                                                                             |
| 🖼️封面下载   | 最高清、无压缩的原始封面图                                                                                                                                        |
| 💬弹幕下载   | 下载 `xml` `json` 原始弹幕（长视频分段保序），并支持转换为样式可定制的 `ass字幕`（自动跳过不兼容的高级/异常弹幕）                                                 |
| 📺NFO刮削    | 顺便下载 poster 和 fanart，轻松将视频加入 emby 等媒体库                                                                                                           |
| 🎞️章节标记   | 将原视频的章节信息嵌入视频文件，使视频在各类播放器中支持章节导航（拉取失败自动降级跳过）                                                                          |
| 🚫广告标记   | 将广告片段以章节的形式嵌入视频文件，配合兼容的播放器可自动跳过广告                                                                                                |
| ⚙️任务管理   | `断点续传` `状态/关键词筛选` `重复任务去重` `原子落盘` `全部继续/暂停/重试失败` `清空已完成记录` `重来` `删除`                                                    |

## 📖 使用方法

以下是原项目主要功能的演示视频：

https://github.com/user-attachments/assets/adf84b93-684f-43f3-9948-6ba527213812

### 1. 安装与便携版覆盖升级

- **便携版升级（推荐）**：先完全退出正在运行的旧版程序，解压 `*_windows_x64_portable.zip`，将其中的 `bilibili-video-downloader.exe` 与 `com.lanyeeee.bilibili-video-downloader-ffmpeg.exe` 覆盖放到原程序目录即可。
- **数据保留说明**：登录状态、`config.json`、下载任务与默认下载目录均保存在 `%APPDATA%\com.lanyeeee.bilibili-video-downloader\` 中，覆盖升级程序不会影响现有数据。
- **Windows SmartScreen 提示**：由于是个人编译的无签名程序，首次运行若弹出「已保护你的电脑」，点击 **「更多信息」→「仍要运行」** 即可。

### 2. 账号登录与画质选择

- 点击右上角头像使用 **二维码登录** 或 **Cookie（SESSDATA）登录**，解锁大会员高画质（8K / 4K / HDR / HiRes）及收藏夹、稍后再看、历史记录、追番追剧等功能。
- 在「配置 → 下载」中可拖拽调整画质、编码与音质优先级，默认已启用 `fourk=1` 参数请求。

### 3. 收藏夹 / 投稿 / 稍后再看一键跨页批量下载

- 打开 **「收藏夹」** → 下拉选择目标收藏夹 → 点击底部 **「全选整个收藏夹」**（自动逐页拉取全部有效视频并跳过失效条目）→ 点击 **「下载勾选视频 (N)」** 加入下载队列；添加过程支持节流保护与 **「停止添加」**。
- **「UP 主投稿」** 与 **「稍后再看」** 同样支持翻页保留勾选与一键跨页全选；多 P 视频在分 P 弹窗内可直接点击 **「下载全部分P (N)」**。

### 4. 多任务并发提速建议

- 在 **「下载任务」** 页顶部可直接调整 **「同时下载」** 任务数（1–8）与 **「分片并发」** 数（1–32），修改后均立即生效，无需重启。
- 建议将「同时下载」设为 **`2~4`**，「分片并发」设为 **`12~24`**（调高可显著提速）；过高并发可能触发 B 站风控限流。

### 5. 下载管理、状态筛选与清空记录

- **「下载中」** 页面顶部支持按状态筛选（下载中 / 排队中 / 已暂停 / 下载失败）及标题/BV 搜索，并提供 **「全部继续 / 全部暂停 / 重试失败」** 一键操作。
- **「已完成」** 页面支持搜索与 **「清空记录」**（仅移除任务列表记录，**不会**删除本地已下载的视频文件）。

### 6. 自定义单层目录命名模板（可选）

如果你希望每个视频各自放在同名文件夹内、去掉合集和分 P 的多层嵌套，可以在「配置 → 命名格式」中参考如下模板：

- **目录格式**：`{episode_title}/{episode_title}`
- **目录格式（分P）**：`{episode_title}/{episode_title}-P{part_order} {part_title}`

## 🔌插件系统（实验性）

- 后端提供进程内动态库插件系统，但非常不成熟
- 有特殊需求建议直接改源码，而不是开发插件
- 这个插件系统**没有做任何安全限制**，这是为了给插件最大的功能性与自由度
- 也正因如此，**任何第三方插件的安全性都无法保证**
- 强烈建议：只使用开源插件，并且自行审查代码后再编译使用
- 不要使用他人发的二进制插件(`dll` / `so` / `dylib`)
- 插件开发文档与示例请看：[src-plugin/examples](src-plugin/examples)

## ⚠️关于被杀毒软件误判为病毒

对于个人开发的项目来说，这个问题几乎是无解的(~~需要购买数字证书给软件签名，甚至给杀毒软件交保护费~~)  
解决办法：

1. 根据下面的**如何构建(build)**，自行编译或通过你自己的 GitHub Actions 编译
2. 仅从本仓库的 [Release页面](https://github.com/inchme/bilibili-video-downloader/releases) 或原项目 [Release页面](https://github.com/lanyeeee/bilibili-video-downloader/releases) 下载，切勿下载来源不明的网盘或社交软件转发文件。

## 🛠️如何构建(build)

### 方式一：GitHub Actions 自动构建（推荐）

本仓库 `.github/workflows/Publish.yml` 已支持手动触发 `workflow_dispatch`：

- `windows_only`（默认 `true`）：仅构建 Windows 安装包与便携版 zip；
- `publish_release`（默认 `false`）：构建完成后是否自动发布到本仓库 Releases；
- `release_tag`（可选）：指定发布时的 Tag 名称（如 `v0.2.1-mod.2`）。

### 方式二：本地构建

前提：已安装 [Rust](https://www.rust-lang.org/tools/install)、[Node](https://nodejs.org/en) 和 [pnpm](https://pnpm.io/installation)。

#### 1. 克隆本仓库

```bash
git clone https://github.com/inchme/bilibili-video-downloader.git
```

#### 2. 安装依赖

```bash
cd bilibili-video-downloader
pnpm install
```

#### 3. 构建(build)

```bash
pnpm tauri build
```

## 🤝关于分支与同步上游

本仓库为基于原作者 [lanyeeee/bilibili-video-downloader](https://github.com/lanyeeee/bilibili-video-downloader) 的个人修改 Fork。GitHub 页面提示 `This branch is N commits ahead of lanyeeee/bilibili-video-downloader:main` 属于正常现象，说明当前分支包含本仓库新增的修复与优化提交，**请勿点击 `Sync fork → Discard commits`**（会丢弃所有修改）。

如计划向本仓库或上游提交代码，建议先运行：

1. `pnpm format` 以保证代码格式正确
2. `pnpm check` 并确认无报错

## ⚠️免责声明

- 本工具仅作学习、研究、交流使用，使用本工具的用户应自行承担风险
- 本项目基于原作者 [lanyeeee/bilibili-video-downloader](https://github.com/lanyeeee/bilibili-video-downloader) 修改，原版权与 MIT 协议归原作者所有
- 作者与修改者不对使用本工具导致的任何损失、法律纠纷或其他后果负责
- 作者与修改者不对用户使用本工具的行为负责，包括但不限于用户违反法律或任何第三方权益的行为

## 🙏感谢

[lanyeeee/bilibili-video-downloader](https://github.com/lanyeeee/bilibili-video-downloader)（原作者项目）

[bilibili-API-collect](https://github.com/SocialSisterYi/bilibili-API-collect)

[ffmpeg](https://github.com/FFmpeg/FFmpeg)

[danmu2ass](https://github.com/gwy15/danmu2ass)

[BilibiliSponsorBlock](https://github.com/hanydd/BilibiliSponsorBlock)

## 💬其他

原项目通用问题与功能建议可参考上游 [lanyeeee/bilibili-video-downloader](https://github.com/lanyeeee/bilibili-video-downloader)；本修改版相关问题请在本仓库提交 `issue`。
